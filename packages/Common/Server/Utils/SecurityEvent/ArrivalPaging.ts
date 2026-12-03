import TableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import { JSONObject, JSONValue } from "../../../Types/JSON";
import { readClickhouseDate } from "../../../Utils/SecurityEvent/Destinations/SecurityEventRecord";
import { SQL, Statement } from "../AnalyticsDatabase/Statement";

/*
 * WHERE A PAGED READ OF ARRIVALS GOES ON FROM (#12358).
 *
 * The log scan of "Your logs" and the telemetry scans read what arrived in
 * a window a page at a time, in a fixed order: by when each row arrived
 * (createdAt, whole seconds), then by columns that tell the rows of one
 * second apart. A page used to start at an offset into the window, so
 * ClickHouse read and sorted every row of the window before it again: the
 * 50 pages of a busy window read the window 50 times. A page now starts
 * after the last row of the page before - its place - and the bound on
 * createdAt lets the table's index of arrival seconds (idx_created_at) skip
 * the granules before it. The forwarder pages security events the same way
 * (SecurityEventService.findArrivedEvents, #12243).
 */
export interface ArrivalPlace {
  // When the row arrived: a whole second.
  createdAt: Date;
  // The row's values of the read's tie-breaking columns, in their order.
  keys: Array<string>;
}

/*
 * Where a scan stopped part way through a window, as its result keeps it
 * for its next turn.
 */
export interface PartialWindowPlace {
  // The window's start (ISO); "" when the scan read up to the present.
  partialWindowStart: string;
  // How many of the window's rows the scans of it have read.
  partialWindowProcessed: number;
  /*
   * The last of them: when it arrived (ISO) and its keys, where the next
   * turn goes on from. Empty when none was read yet, and in the result of
   * a scan from before #12358, which kept the count alone.
   */
  partialWindowLastArrivedAt: string;
  partialWindowLastKeys: Array<string>;
}

// ORDER BY the arrival second, then `columns`: the order every paged read of arrivals reads in.
export function appendArrivalOrder(
  statement: Statement,
  columns: ReadonlyArray<string>,
): void {
  statement.append(
    ` ORDER BY ${["createdAt", ...columns]
      .map((column: string): string => {
        return `${column} ASC`;
      })
      .join(", ")}`,
  );
}

/*
 * " AND" the rows after a place, in a read ordered by appendArrivalOrder:
 * a later second, or the same second and later keys. The bound on the
 * second alone is what an index of createdAt reads; the keys only tell
 * apart the rows of the place's own second. `columns` are the code's own
 * names, never a caller's.
 */
export function appendAfterArrivalPlace(
  statement: Statement,
  data: { columns: ReadonlyArray<string>; after: ArrivalPlace },
): void {
  if (
    data.columns.length === 0 ||
    data.after.keys.length !== data.columns.length
  ) {
    throw new Error(
      `A place in a read of arrivals has ${data.after.keys.length} keys, and the read is ordered by ${data.columns.length} columns after createdAt (${data.columns.join(", ")}).`,
    );
  }

  statement.append(
    SQL` AND createdAt >= ${{
      type: TableColumnType.Date,
      value: data.after.createdAt,
    }} AND (createdAt > ${{
      type: TableColumnType.Date,
      value: data.after.createdAt,
    }}`,
  );

  // In its second: equal on each key before one, and past the place on it.
  for (let index: number = 0; index < data.columns.length; index++) {
    statement.append(" OR (");

    for (let before: number = 0; before < index; before++) {
      statement.append(`${data.columns[before]!} = `);
      statement.append(
        SQL`${{ type: TableColumnType.Text, value: data.after.keys[before]! }}`,
      );
      statement.append(" AND ");
    }

    statement.append(`${data.columns[index]!} > `);
    statement.append(
      SQL`${{ type: TableColumnType.Text, value: data.after.keys[index]! }}`,
    );
    statement.append(")");
  }

  statement.append(")");
}

/*
 * The place of a row a read returned: its createdAt and its values of
 * `columns`. null when it lacks one; the reads that page select them all,
 * and createdAt is a required column.
 */
export function readArrivalPlace(
  row: JSONObject | undefined,
  columns: ReadonlyArray<string>,
): ArrivalPlace | null {
  if (!row) {
    return null;
  }

  const createdAt: Date | null = readClickhouseDate(row["createdAt"]);

  if (!createdAt) {
    return null;
  }

  const keys: Array<string> = [];

  for (const column of columns) {
    const value: JSONValue | undefined = row[column];

    if (typeof value !== "string") {
      return null;
    }

    keys.push(value);
  }

  return { createdAt, keys };
}

/*
 * Where a page ended: the place of its last row, null for a page that came
 * back empty. Every row of the reads that page has one, so a row without
 * it is an error, not a guess: the page after it would read this one
 * again. `rowName` names a row in the error ("log line").
 */
export function readPageEnd(
  rows: Array<JSONObject>,
  columns: ReadonlyArray<string>,
  rowName: string,
): ArrivalPlace | null {
  if (rows.length === 0) {
    return null;
  }

  const place: ArrivalPlace | null = readArrivalPlace(
    rows[rows.length - 1],
    columns,
  );

  if (!place) {
    throw new Error(
      `A ${rowName} the security scan read has no arrival time or no ${columns.join(" or ")}, so where the scan got to in its window cannot be kept.`,
    );
  }

  return place;
}

// Keep where a scan stopped in a window, for its next turn to go on from.
export function keepPartialWindowPlace(
  result: PartialWindowPlace,
  data: { windowStart: Date; processed: number; after: ArrivalPlace | null },
): void {
  result.partialWindowStart = data.windowStart.toISOString();
  result.partialWindowProcessed = data.processed;
  result.partialWindowLastArrivedAt = data.after
    ? data.after.createdAt.toISOString()
    : "";
  result.partialWindowLastKeys = data.after ? [...data.after.keys] : [];
}

function readCount(value: JSONValue | undefined): number {
  const count: number = typeof value === "number" ? value : Number(value);

  return Number.isFinite(count) && count > 0 ? Math.trunc(count) : 0;
}

/*
 * Where a scan goes on from in the window its cursor is at: the place its
 * last turn kept there, and how many of the window's rows were read. None
 * when the last turn stopped in another window, or reached the present.
 */
export function readPartialWindowPlace(
  previous: JSONObject,
  cursor: Date,
): { after: ArrivalPlace | null; processed: number } {
  if (previous["partialWindowStart"] !== cursor.toISOString()) {
    return { after: null, processed: 0 };
  }

  const processed: number = readCount(previous["partialWindowProcessed"]);
  const lastArrivedAt: JSONValue | undefined =
    previous["partialWindowLastArrivedAt"];
  const lastKeys: JSONValue | undefined = previous["partialWindowLastKeys"];
  const createdAt: Date | null =
    typeof lastArrivedAt === "string" && lastArrivedAt
      ? new Date(lastArrivedAt)
      : null;

  if (
    !createdAt ||
    Number.isNaN(createdAt.getTime()) ||
    !Array.isArray(lastKeys) ||
    lastKeys.length === 0 ||
    !lastKeys.every((key: JSONValue): boolean => {
      return typeof key === "string";
    })
  ) {
    return { after: null, processed };
  }

  return {
    after: { createdAt, keys: [...(lastKeys as Array<string>)] },
    processed,
  };
}
