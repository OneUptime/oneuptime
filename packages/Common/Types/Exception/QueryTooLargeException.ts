import Exception from "./Exception";
import ExceptionCode from "./ExceptionCode";
import ErrorClass from "../Telemetry/ErrorClass";

// Which of its bounds a read the database refused ran into.
export enum QueryReadLimit {
  // max_rows_to_read: the rows it reads (TOO_MANY_ROWS).
  Rows = "rows",
  // max_bytes_to_read: the bytes it reads (TOO_MANY_BYTES).
  Bytes = "bytes",
  // max_result_rows or max_result_bytes: its answer (TOO_MANY_ROWS_OR_BYTES).
  Result = "result",
}

/*
 * A read the database refused for being bigger than one read may be (issue
 * #12263): ClickHouse's max_rows_to_read, max_bytes_to_read or
 * max_result_rows, from the read's guardrail tier (QuerySettingsHelper) or
 * the operator's CLICKHOUSE_READ_MAX_* floor, would be passed. Not a bug: the
 * question asks for more than one read may answer, and the same question is
 * refused every time, so its message says what to change - a shorter time
 * range or more specific filters.
 *
 * Answered with 400: what was asked is refused, as it is asked. Not 504 like
 * a QueryTimeoutException: the database did answer, at once, and asking again
 * gets the same answer. Not 422, which this API answers a caller without
 * permission with (NotAuthorizedException). The Dashboard shows the message
 * where the results go (TelemetryLoadError).
 */
export default class QueryTooLargeException extends Exception {
  public readonly limit: QueryReadLimit;

  public constructor(message: string, limit: QueryReadLimit) {
    super(ExceptionCode.BadRequestException, message);
    this.limit = limit;
  }

  /*
   * The caller asked for more than a read may answer. Nothing is broken.
   * Promoted back to CodeFault by ErrorClassResolver when it is raised
   * outside an HTTP request: a worker's read that runs into its own bounds
   * is a read of ours that asks for too much.
   */
  protected override getErrorClass(): ErrorClass {
    return ErrorClass.UserError;
  }
}
