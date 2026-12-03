import { JSONObject, JSONValue } from "../../../Types/JSON";
import { JSON_EACH_ROW_CHUNK_CHARS } from "./JsonEachRowBody";

/*
 * ---------------------------------------------------------------------------
 * AN INSERT'S BODY WITH ITS COLUMNS NAMED ONCE, NOT IN EVERY ROW (#12225).
 *
 * A JSONEachRow row is an object, so every row names every column it fills.
 * A span's 51 keys take some 730 bytes, a metric point's 40 some 580: a
 * quarter to a half of the row. JSON.stringify writes them on the worker,
 * gzip compresses them, and ClickHouse looks each one up as it reads.
 * JSONCompactEachRowWithNames names the columns once, on the body's first
 * line, and writes each row as an array of its values in that order:
 *
 *   ["_id","projectId","name"]
 *   ["019a…","6f0d…","GET /"]
 *
 * ClickHouse reads the names the way it reads JSONEachRow's keys. It skips a
 * name the table does not have (input_format_skip_unknown_fields, on by
 * default for both formats), and a column no name lists gets its DEFAULT.
 * So a model column that a replica does not have yet fails no insert, which
 * it would in an explicit `INSERT INTO t (c1, ...)` column list.
 *
 * Rows of one batch may write different keys. The header names every key
 * any of them writes, and a row that leaves one out gets a null for it.
 * ClickHouse stores that null as it stores a column left out
 * (input_format_null_as_default), except in a Nullable column with a
 * DEFAULT: there a null is NULL, and a column left out is its DEFAULT.
 * `mayBeNull` names the columns where a null and a missing key store the
 * same thing. If a row leaves out any other column, encode returns null and
 * the rows go as JSONEachRow, as before.
 *
 * A row writes what JSON.stringify would write for it: its own enumerable
 * keys, minus any whose value is undefined, a function or a symbol. A row
 * that JSON.stringify would write some other way (one with a toJSON, an
 * array, anything that is not an object) goes as JSONEachRow too.
 * ---------------------------------------------------------------------------
 */

export const JSON_COMPACT_EACH_ROW_WITH_NAMES: string =
  "JSONCompactEachRowWithNames";

/*
 * The settings sent with every compact insert. They are set here, not left
 * to a server profile that could change how the body is read:
 *
 * - input_format_with_names_use_header: the first line names the columns.
 *   With it off, ClickHouse would skip that line and read each row in the
 *   table's own column order.
 * - input_format_null_as_default: a null in a column that is not Nullable
 *   gets the column's DEFAULT, as a key left out does.
 */
export const JSON_COMPACT_EACH_ROW_INSERT_SETTINGS: {
  input_format_with_names_use_header: 1;
  input_format_null_as_default: 1;
} = {
  input_format_with_names_use_header: 1,
  input_format_null_as_default: 1,
};

/*
 * On by default. CLICKHOUSE_INSERT_JSON_COMPACT=false (or 0, or no) makes
 * every insert JSONEachRow again, without a release.
 */
export function isJsonCompactInsertEnabled(): boolean {
  const raw: string = (process.env["CLICKHOUSE_INSERT_JSON_COMPACT"] || "")
    .trim()
    .toLowerCase();
  return raw !== "false" && raw !== "0" && raw !== "no";
}

// What JSON.stringify writes for a key: not undefined, a function or a symbol.
function isWritten(value: unknown): boolean {
  return (
    value !== undefined &&
    typeof value !== "function" &&
    typeof value !== "symbol"
  );
}

/*
 * An object JSON.stringify writes key by key, as its own enumerable keys:
 * not an array, and without a toJSON of its own.
 */
function isRowObject(row: unknown): row is JSONObject {
  return (
    typeof row === "object" &&
    row !== null &&
    !Array.isArray(row) &&
    typeof (row as { toJSON?: unknown }).toJSON !== "function"
  );
}

/*
 * A row whose for...in lists exactly its own enumerable keys, in
 * Object.keys order: a plain object (or one with no prototype at all), as
 * long as nothing enumerable has been added to Object.prototype.
 */
function isPlainRow(row: unknown): row is JSONObject {
  if (!isRowObject(row)) {
    return false;
  }

  const prototype: unknown = Object.getPrototypeOf(row);
  return prototype === Object.prototype || prototype === null;
}

function objectPrototypeHasNoEnumerableKeys(): boolean {
  return Object.keys(Object.prototype).length === 0;
}

export default class JsonCompactEachRowBody {
  /*
   * The rows as a JSONCompactEachRowWithNames body, in pieces as
   * JsonEachRowBody.encode cuts them. Returns null when the rows have to go
   * as JSONEachRow (see above). A row JSON.stringify cannot write (a
   * BigInt, a cycle) throws before any request is made, as it does for
   * JSONEachRow.
   */
  public static encode(
    rows: ReadonlyArray<JSONObject>,
    mayBeNull: (column: string) => boolean,
    chunkChars: number = JSON_EACH_ROW_CHUNK_CHARS,
  ): Array<Buffer> | null {
    if (rows.length === 0) {
      return [];
    }

    if (objectPrototypeHasNoEnumerableKeys()) {
      const alike: Array<Buffer> | null = JsonCompactEachRowBody.encodeAlike(
        rows,
        chunkChars,
      );

      if (alike) {
        return alike;
      }
    }

    return JsonCompactEachRowBody.encodeUnalike(rows, mayBeNull, chunkChars);
  }

  /*
   * Rows that all write the first row's keys, in the same order: the rows
   * of one builder, which is almost every batch. A for...in over each row
   * checks its keys against the header and takes each value as it goes,
   * which costs less than JSON.stringify writing the keys. Returns null at
   * the first row that differs, and the batch is written again by
   * encodeUnalike.
   *
   * A batch is the rows of one submission after another, so rows that
   * differ come in runs. The last row and the middle one are looked at
   * first: if either differs, the batch goes to encodeUnalike before any row
   * is written twice.
   */
  private static encodeAlike(
    rows: ReadonlyArray<JSONObject>,
    chunkChars: number,
  ): Array<Buffer> | null {
    const columns: Array<string> | null = JsonCompactEachRowBody.columnsOf(
      rows[0],
    );

    if (!columns) {
      return null;
    }

    const values: Array<JSONValue> = new Array(columns.length);

    if (
      !JsonCompactEachRowBody.takeValues(
        rows[rows.length - 1],
        columns,
        values,
      ) ||
      !JsonCompactEachRowBody.takeValues(
        rows[Math.floor(rows.length / 2)],
        columns,
        values,
      )
    ) {
      return null;
    }

    const chunks: Array<Buffer> = [];
    let chunk: string = JSON.stringify(columns) + "\n";

    for (const row of rows) {
      if (!JsonCompactEachRowBody.takeValues(row, columns, values)) {
        return null;
      }

      chunk += JSON.stringify(values) + "\n";

      if (chunk.length >= chunkChars) {
        chunks.push(Buffer.from(chunk, "utf-8"));
        chunk = "";
      }
    }

    if (chunk.length > 0) {
      chunks.push(Buffer.from(chunk, "utf-8"));
    }

    return chunks;
  }

  // The keys a plain row writes, in order, or null if it leaves one unwritten.
  private static columnsOf(row: unknown): Array<string> | null {
    if (!isPlainRow(row)) {
      return null;
    }

    const columns: Array<string> = [];

    for (const key in row) {
      if (!isWritten(row[key])) {
        return null;
      }

      columns.push(key);
    }

    return columns;
  }

  /*
   * Puts the row's values in `values`, if it is a plain row that writes
   * exactly these columns, in this order. Otherwise returns false.
   */
  private static takeValues(
    row: unknown,
    columns: ReadonlyArray<string>,
    values: Array<JSONValue>,
  ): boolean {
    if (!isPlainRow(row)) {
      return false;
    }

    let column: number = 0;

    for (const key in row) {
      const value: JSONValue | undefined = row[key];

      if (key !== columns[column] || !isWritten(value)) {
        return false;
      }

      values[column] = value as JSONValue;
      column++;
    }

    return column === columns.length;
  }

  /*
   * Any other rows: the header names every key any row writes, in the
   * order the rows first write them, and a row gets a null for each one it
   * leaves out. If it leaves out a column that may not be null, the result
   * is null and the batch goes as JSONEachRow. Only own enumerable keys
   * count (Object.keys), as for JSON.stringify.
   */
  private static encodeUnalike(
    rows: ReadonlyArray<JSONObject>,
    mayBeNull: (column: string) => boolean,
    chunkChars: number,
  ): Array<Buffer> | null {
    const columnIndex: Map<string, number> = new Map();
    const columns: Array<string> = [];
    const rowsWriting: Array<number> = [];

    for (const row of rows) {
      if (!isRowObject(row)) {
        return null;
      }

      for (const key of Object.keys(row)) {
        if (!isWritten(row[key])) {
          continue;
        }

        let column: number | undefined = columnIndex.get(key);

        if (column === undefined) {
          column = columns.length;
          columnIndex.set(key, column);
          columns.push(key);
          rowsWriting.push(0);
        }

        rowsWriting[column] = rowsWriting[column]! + 1;
      }
    }

    for (let column: number = 0; column < columns.length; column++) {
      if (rowsWriting[column]! < rows.length && !mayBeNull(columns[column]!)) {
        return null;
      }
    }

    const values: Array<JSONValue | null> = new Array(columns.length);
    const chunks: Array<Buffer> = [];
    let chunk: string = JSON.stringify(columns) + "\n";

    for (const row of rows) {
      values.fill(null);

      for (const key of Object.keys(row)) {
        const value: JSONValue | undefined = row[key];

        if (isWritten(value)) {
          values[columnIndex.get(key)!] = value as JSONValue;
        }
      }

      chunk += JSON.stringify(values) + "\n";

      if (chunk.length >= chunkChars) {
        chunks.push(Buffer.from(chunk, "utf-8"));
        chunk = "";
      }
    }

    if (chunk.length > 0) {
      chunks.push(Buffer.from(chunk, "utf-8"));
    }

    return chunks;
  }
}
