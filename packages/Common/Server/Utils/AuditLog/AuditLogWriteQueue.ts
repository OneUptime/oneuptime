import Queue, { QueueJob, QueueName } from "../../Infrastructure/Queue";
import Redis from "../../Infrastructure/Redis";
import AuditLogService from "../../Services/AuditLogService";
import { CREATE_ASYNC_INSERT_BUSY_TIMEOUT_MS } from "../AnalyticsDatabase/StatementGenerator";
import logger from "../Logger";
import AuditLog from "../../../Models/AnalyticsModels/AuditLog";
import AnalyticsTableColumn from "../../../Types/AnalyticsDatabase/TableColumn";
import TableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import OneUptimeDate from "../../../Types/Date";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject, JSONValue } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";

/*
 * AUDIT LOG ENTRIES ARE STORED BY WORKERS, NOT WAITED FOR (#12230).
 *
 * Every audited create, update and delete wrote its entry with an INSERT
 * that waited for ClickHouse to store it (#11819): the async-insert
 * buffer's busy timeout, then the part. That is tens of milliseconds on
 * each audited row of an API request or a job, one row after another, so a
 * change of 200 records waited on 200 inserts.
 *
 * Now the recorder hands the entries it built to this queue - one Valkey
 * write, before the change returns - and a worker stores them:
 *
 *   - A job carries each entry as the row ClickHouse stores (toRow), each
 *     value as the create's INSERT writes it. The entry's id is given when
 *     it is queued, so every try of the job stores the same entry.
 *   - An entry is timed (createdAt) when a worker stores it, as the create
 *     timed it when it wrote the row: normally a moment after the change.
 *     The audit log's exports and the security scan read entries in the
 *     order of that time, up to a minute and 15 seconds behind it, and never
 *     go back. An entry timed when it was queued, and stored later - after
 *     ClickHouse refused it, or while no worker ran - would fall behind what
 *     they had read, and never be exported or scanned.
 *   - The worker inserts the rows as the create did: an async insert that
 *     waits for ClickHouse to store them (shouldWaitForAsyncInsert), within
 *     the create's busy timeout. An insert ClickHouse refuses fails the
 *     job, and the job is tried again for about a day (JOB_ATTEMPTS,
 *     JOB_BACKOFF_MS), where the recorder used to log the refusal and lose
 *     the entry. A job that still fails is kept with the queue's failed
 *     jobs (Queue.getFinishedJobRetention).
 *   - A server that stops once the change has returned loses nothing: the
 *     entries are in Valkey, for whichever worker is up.
 *
 * The recorder writes the entries itself, as it did before, when the queue
 * cannot take them (add returns those): AUDIT_LOG_WRITE_IN_QUEUE=false,
 * Valkey not connected, or an add that failed or took longer than
 * ADD_WAITED_FOR_AT_MOST_MS. After such an add the queue is passed over for
 * QUEUE_PASSED_OVER_AFTER_FAILURE_MS, so a Valkey that hangs costs one
 * wait, not one per entry. A job that lands after its add was given up on
 * is taken back; if a worker took it first, its entries are stored twice,
 * with the same ids. Servers that run no queue workers
 * (DISABLE_QUEUE_WORKERS=true) queue entries, and the worker servers store
 * them.
 */

export const AUDIT_LOG_WRITE_JOB: string = "AuditLogWrite";

// What a job carries: its entries, as the rows ClickHouse stores, but for createdAt.
export interface AuditLogWriteJobData extends JSONObject {
  rows: Array<JSONObject>;
}

// The column a worker writes as it stores an entry: when it was stored.
const STORED_AT_COLUMN: string = "createdAt";

// What a column takes, as the create's refusal names it (StatementGenerator).
const EXPECTED_VALUES: Partial<Record<TableColumnType, string>> = {
  [TableColumnType.ObjectID]: "an ID",
  [TableColumnType.Text]: "text",
  [TableColumnType.Date]: "a date and time",
};

function isPlainObject(value: unknown): boolean {
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    return false;
  }

  const prototype: unknown = Object.getPrototypeOf(value);

  return prototype === Object.prototype || prototype === null;
}

export default class AuditLogWriteQueue {
  // How many entries one job carries at most.
  public static MAX_ENTRIES_PER_JOB: number = 100;

  // How long a change waits for its entries' job to be added before it writes them itself.
  public static ADD_WAITED_FOR_AT_MOST_MS: number = 1_000;

  // How long the queue is passed over once an add failed or took too long.
  public static QUEUE_PASSED_OVER_AFTER_FAILURE_MS: number = 30_000;

  /*
   * How many times a job is tried in all. The first retry is JOB_BACKOFF_MS
   * after a failure, and each next one twice as late (BullMQ's exponential
   * backoff): 15 tries over about 23 hours.
   */
  public static JOB_ATTEMPTS: number = 15;
  public static JOB_BACKOFF_MS: number = 5_000;

  // Until when (epoch ms) entries are written directly, after a failed add.
  public static queuePassedOverUntil: number = 0;

  public static isEnabled(): boolean {
    return (
      (process.env["AUDIT_LOG_WRITE_IN_QUEUE"] || "").trim().toLowerCase() !==
      "false"
    );
  }

  /*
   * Queues the entries for a worker to store. Returns the entries it did not
   * queue - all of them when the queue cannot take them now - for the caller
   * to write as it did before. An entry that cannot be stored (a required
   * column without a value, a value of the wrong type) throws, as its
   * INSERT would have, and nothing is queued.
   */
  public static async add(entries: Array<AuditLog>): Promise<Array<AuditLog>> {
    if (entries.length === 0) {
      return [];
    }

    if (!this.canQueue()) {
      return entries;
    }

    const rows: Array<JSONObject> = entries.map(
      (entry: AuditLog): JSONObject => {
        return AuditLogWriteQueue.toRow(entry);
      },
    );

    for (
      let start: number = 0;
      start < rows.length;
      start += this.MAX_ENTRIES_PER_JOB
    ) {
      try {
        await this.addJob(rows.slice(start, start + this.MAX_ENTRIES_PER_JOB));
      } catch (err) {
        this.queuePassedOverUntil =
          Date.now() + this.QUEUE_PASSED_OVER_AFTER_FAILURE_MS;

        logger.warn(
          `AuditLog: could not queue ${entries.length - start} entries for a worker to store, so they are written now, and so are the entries of the next ${Math.round(this.QUEUE_PASSED_OVER_AFTER_FAILURE_MS / 1000)} seconds: ${err}`,
        );

        return entries.slice(start);
      }
    }

    return [];
  }

  /*
   * A worker's job: stores its entries, timed now. A failure is thrown, so
   * BullMQ tries the job again (JOB_ATTEMPTS). A job with nothing to store -
   * not one this queue added - is logged and done.
   */
  public static async run(job: QueueJob): Promise<void> {
    const rows: Array<JSONObject> = this.readRows(job.data);

    if (rows.length === 0) {
      logger.error(
        `AuditLog: job ${job.id} has no entries to store; nothing was written.`,
      );
      return;
    }

    const storedAt: string = OneUptimeDate.toClickhouseDateTime(
      OneUptimeDate.getCurrentDate(),
    );

    await AuditLogService.insertJsonRows(
      rows.map((row: JSONObject): JSONObject => {
        return { ...row, [STORED_AT_COLUMN]: storedAt };
      }),
      {
        clickhouseSettings: {
          async_insert_busy_timeout_ms: CREATE_ASYNC_INSERT_BUSY_TIMEOUT_MS,
        },
      },
    );
  }

  /*
   * The row a worker stores for an entry, but for createdAt, which the
   * worker writes (run). Each value is written as the create's INSERT
   * writes it (StatementGenerator's CREATE_VALUE_WRITERS): an id or text as
   * text, a time as ClickHouse reads one, JSON as its text. A column with
   * no value is left out, and ClickHouse stores what the INSERT's NULL
   * stores. A required column with no value takes its default (changes:
   * []), and one without a default is refused, as the create refuses it.
   * The entry is given its id here.
   */
  public static toRow(entry: AuditLog): JSONObject {
    if (!entry.id) {
      entry.id = ObjectID.generateTimeOrdered();
    }

    const row: JSONObject = {};

    for (const column of entry.getTableColumns()) {
      if (column.key === STORED_AT_COLUMN) {
        continue;
      }

      let value: unknown = entry.getColumnValue(column.key);

      if ((value === undefined || value === null) && column.required) {
        if (!column.isDefaultValueColumn) {
          throw new BadDataException(`${column.key} is required.`);
        }

        value = column.defaultValue;
      }

      // The INSERT writes NULL for no value, and for an empty one.
      if (!value && value !== 0 && value !== false) {
        continue;
      }

      row[column.key] = this.toRowValue(value, column);
    }

    return row;
  }

  private static canQueue(): boolean {
    return (
      this.isEnabled() &&
      Boolean(Redis.getClient()) &&
      Redis.isConnected() &&
      Date.now() >= this.queuePassedOverUntil
    );
  }

  private static toRowValue(
    value: unknown,
    column: AnalyticsTableColumn,
  ): JSONValue {
    switch (column.type) {
      case TableColumnType.ObjectID:
      case TableColumnType.Text: {
        // Text, an id, a number or a boolean, as text. A list or an object is none.
        if (Array.isArray(value) || isPlainObject(value)) {
          break;
        }

        return String(value);
      }

      case TableColumnType.JSON:
      case TableColumnType.JSONArray: {
        return JSON.stringify(value);
      }

      case TableColumnType.Date: {
        const date: Date | null =
          value instanceof Date
            ? value
            : typeof value === "string"
              ? OneUptimeDate.fromString(value)
              : null;

        if (date && !Number.isNaN(date.getTime())) {
          return OneUptimeDate.toClickhouseDateTime(date);
        }

        break;
      }

      default: {
        throw new BadDataException(
          `${column.key} is a ${column.type} column, which an audit log entry is not queued with.`,
        );
      }
    }

    throw new BadDataException(
      `Invalid value for ${column.key}. It must be ${EXPECTED_VALUES[column.type]}.`,
    );
  }

  private static readRows(data: unknown): Array<JSONObject> {
    const rows: unknown = (data as Partial<AuditLogWriteJobData> | undefined)
      ?.rows;

    if (!Array.isArray(rows)) {
      return [];
    }

    return rows.filter((row: unknown): row is JSONObject => {
      return isPlainObject(row);
    });
  }

  private static async addJob(rows: Array<JSONObject>): Promise<void> {
    const data: AuditLogWriteJobData = { rows };

    const adding: Promise<QueueJob> = Queue.addJob(
      QueueName.AuditLogWrite,
      // The first entry's id: time-ordered, and no other job's.
      `audit-log-write-${String(rows[0]!["_id"])}`,
      AUDIT_LOG_WRITE_JOB,
      data,
      {
        // The id names entries just recorded: there is no older job to look for.
        skipExistenceCheck: true,
        attempts: this.JOB_ATTEMPTS,
        backoffDelayInMs: this.JOB_BACKOFF_MS,
      },
    );

    let timer: ReturnType<typeof setTimeout> | undefined = undefined;

    const timedOut: Promise<null> = new Promise<null>(
      (resolve: (value: null) => void): void => {
        timer = setTimeout((): void => {
          resolve(null);
        }, this.ADD_WAITED_FOR_AT_MOST_MS);
        (timer as { unref?: () => void }).unref?.();
      },
    );

    let job: QueueJob | null = null;

    try {
      job = await Promise.race([adding, timedOut]);
    } finally {
      clearTimeout(timer);
    }

    if (job) {
      return;
    }

    // A job that lands after all is taken back: its entries are written now.
    adding.then(
      async (late: QueueJob): Promise<void> => {
        try {
          await late.remove();
        } catch (err) {
          logger.warn(
            `AuditLog: job ${late.id} was added too late and could not be taken back, so a worker may store its entries a second time: ${err}`,
          );
        }
      },
      (): void => {
        // Never added: there is nothing to take back.
      },
    );

    throw new Error(
      `The job was not added within ${this.ADD_WAITED_FOR_AT_MOST_MS} ms.`,
    );
  }
}
