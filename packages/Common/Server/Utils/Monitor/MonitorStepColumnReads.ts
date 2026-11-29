import logger from "../Logger";
import {
  MONITOR_STEP_ID_ATTRIBUTE,
  MONITOR_STEP_ID_COLUMN,
} from "../../../Types/Monitor/MonitorStepIdColumn";

/*
 * WHETHER A MONITOR'S READS FILTER A STEP BY ITS COLUMN (#11581).
 *
 * A window of one step - an over-time window, a counted window, a previous
 * check (MetricService.readMonitorWindowRows, summarizeMonitorChecks,
 * readPreviousMonitorChecks) - can filter the step by the metric table's
 * monitorStepId column rather than by attributes['monitorStepId']. That
 * pays when the step is all the read takes from the map, the table's widest
 * column: an over-time window, which reads each row's time and value, then
 * reads no part of the map at all. A read that decodes the map anyway - for
 * a disk it filters by, a probe it groups by or hands back - gets the step
 * from it at no extra cost, where the column would only add its own bytes;
 * so it keeps reading the step from the map (filtersOnlyByStep).
 *
 * The column reaches a table when the schema is synced - by the migrate
 * Job, or a worker as it boots - and pods of the new release read before
 * then: the migrate Job does not hold the upgrade back (migrate.hook=false),
 * and on a cluster a host can apply the ON CLUSTER ALTER after the others.
 * ClickHouse refuses a read that names a column a table it reads does not
 * have (UNKNOWN_IDENTIFIER, on the host it was sent to or from a shard's).
 * So such a read is sent again with the step read from the map, as reads
 * were sent before the column, and for the next five minutes every read
 * filters the map without trying; then the column is tried again. Each
 * MetricService keeps its own, so a process tries at most once every five
 * minutes while a table goes without.
 */
export const MONITOR_STEP_COLUMN_RETRY_AFTER_MS: number = 5 * 60 * 1000;

/*
 * How ClickHouse refuses a column a table does not have: UNKNOWN_IDENTIFIER
 * from either analyzer, through a Distributed table or not;
 * NO_SUCH_COLUMN_IN_TABLE and NOT_FOUND_COLUMN_IN_BLOCK where a table's
 * parts or a shard's answer lack it. Read from the client's error, which
 * names the code as a string.
 */
const MISSING_COLUMN_ERROR_CODES: Set<string> = new Set(["47", "16", "10"]);

const MISSING_COLUMN_ERROR_TYPES: Set<string> = new Set([
  "UNKNOWN_IDENTIFIER",
  "NO_SUCH_COLUMN_IN_TABLE",
  "NOT_FOUND_COLUMN_IN_BLOCK",
]);

export default class MonitorStepColumnReads {
  // When a read may try the column again; 0 while nothing refused it.
  private refusedUntil: number = 0;

  // Whether a read's attribute filter takes a step at all.
  public static filtersStep(
    attributes: Record<string, unknown> | undefined | null,
  ): boolean {
    return Boolean(
      attributes &&
        Object.prototype.hasOwnProperty.call(
          attributes,
          MONITOR_STEP_ID_ATTRIBUTE,
        ),
    );
  }

  /*
   * Whether the step is all a read takes from the attributes map: it filters
   * by the step and by no other attribute, and reads or groups by none
   * (readAttributeKeys). Such a read filters the step by its column and
   * leaves the map alone; any other reads the step from the map it decodes
   * anyway.
   */
  public static filtersOnlyByStep(data: {
    attributes: Record<string, unknown> | undefined | null;
    readAttributeKeys: Array<string>;
  }): boolean {
    if (!MonitorStepColumnReads.filtersStep(data.attributes)) {
      return false;
    }

    if (data.readAttributeKeys.length > 0) {
      return false;
    }

    return Object.keys(data.attributes || {}).every((key: string): boolean => {
      return key === MONITOR_STEP_ID_ATTRIBUTE;
    });
  }

  /*
   * Whether ClickHouse refused a read because a table it reads has no
   * monitorStepId column yet. Only that refusal: anything else - a timeout,
   * a refusal of anything else - is the read's own failure.
   */
  public static isMissingColumnError(error: unknown): boolean {
    if (!error || typeof error !== "object") {
      return false;
    }

    const code: string = String((error as { code?: unknown }).code ?? "");
    const type: string = String((error as { type?: unknown }).type ?? "");
    const message: string = String(
      (error as { message?: unknown }).message ?? "",
    );

    const isMissingColumn: boolean =
      MISSING_COLUMN_ERROR_CODES.has(code) ||
      MISSING_COLUMN_ERROR_TYPES.has(type) ||
      Array.from(MISSING_COLUMN_ERROR_TYPES).some(
        (errorType: string): boolean => {
          return message.includes(`(${errorType})`);
        },
      );

    return isMissingColumn && message.includes(MONITOR_STEP_ID_COLUMN);
  }

  // Whether a read filters its step by the column now.
  public readsColumn(now: number = Date.now()): boolean {
    return now >= this.refusedUntil;
  }

  /*
   * ClickHouse refused the column: reads filter the map until the five
   * minutes are out. Said once each time, not for every read in between.
   */
  public markRefused(error: unknown, now: number = Date.now()): void {
    const wasReadingColumn: boolean = this.readsColumn(now);

    this.refusedUntil = now + MONITOR_STEP_COLUMN_RETRY_AFTER_MS;

    if (wasReadingColumn) {
      logger.warn(
        `MetricService: a table monitor checks are read from has no ${MONITOR_STEP_ID_COLUMN} column yet - the migrate Job adds it - so monitor windows filter their step by attributes['${MONITOR_STEP_ID_ATTRIBUTE}'] for the next ${Math.round(
          MONITOR_STEP_COLUMN_RETRY_AFTER_MS / 60000,
        )} minutes, then try the column again. ClickHouse said: ${
          error instanceof Error ? error.message : String(error)
        }`.slice(0, 2000),
      );
    }
  }

  // Back to reading the column at once.
  public reset(): void {
    this.refusedUntil = 0;
  }
}
