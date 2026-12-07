import BadDataException from "../Exception/BadDataException";
import { JSONObject } from "../JSON";
import type { TableColumnMetadata } from "./TableColumn";
import TableColumnType from "./TableColumnType";

/*
 * HOW MANY RECORDS THERE ARE OF EACH VALUE OF A FEW COLUMNS, IN ONE READ
 * (#12436).
 *
 * A strip of tiles over a list - Operational, Degraded, Offline and Paused
 * over the monitors - asked one count a tile: four requests, and four
 * scans of the table with the same filters, again on every refresh. One
 * grouped count answers them all:
 *
 *   POST /<a model's path>/count-by-group
 *   { "query": <as a count's>, "groupBy": ["currentMonitorStatusId", "disableActiveMonitoring"] }
 *
 * is answered with each group of the records the query matches - the
 * values of the columns named, and how many records hold them - read as
 * the reader may read them (DatabaseService.countByGroup): their own
 * records, and only by columns they may read.
 */

export const COUNT_BY_GROUP_ROUTE: string = "/count-by-group";

// The most columns one read groups by.
export const COUNT_BY_GROUP_MAX_COLUMNS: number = 3;

/*
 * The most groups one answer holds, the largest first; more are said to be
 * left out (hasMore). A strip's groups are a handful: a status, a kind.
 */
export const COUNT_BY_GROUP_MAX_GROUPS: number = 1000;

/*
 * The kinds of column a grouped count may group on: an id, a flag, a
 * number, a short text such as a status or a kind. Never a relation, a
 * long text, a JSON document or a date, whose groups are as many as the
 * rows.
 */
export const COUNT_BY_GROUP_COLUMN_TYPES: ReadonlyArray<TableColumnType> = [
  TableColumnType.ObjectID,
  TableColumnType.Boolean,
  TableColumnType.ShortText,
  TableColumnType.MonitorType,
  TableColumnType.WorkflowStatus,
  TableColumnType.SmallNumber,
  TableColumnType.Number,
  TableColumnType.BigNumber,
  TableColumnType.SmallPositiveNumber,
  TableColumnType.PositiveNumber,
  TableColumnType.BigPositiveNumber,
];

/*
 * Whether a grouped count may group on a column: one of a kind with few
 * values (COUNT_BY_GROUP_COLUMN_TYPES), that holds nothing secret, and is
 * not the record's own id or a column unique to it - each would be a group
 * a record. Whether the reader may read it, the read says
 * (DatabaseService.countByGroup); the spec and the API reference list the
 * columns this allows (DeveloperDocs/CountByGroupFacts).
 */
export function isCountByGroupColumn(
  name: string,
  column: TableColumnMetadata,
): boolean {
  return (
    name !== "_id" &&
    !column.unique &&
    !column.hashed &&
    !column.encrypted &&
    !column.secret &&
    !column.shownOnce &&
    COUNT_BY_GROUP_COLUMN_TYPES.includes(column.type)
  );
}

// A grouped column's value: what the database holds, as JSON.
export type CountByGroupValue = string | number | boolean | null;

export interface CountByGroupRow {
  // Each grouped column's value, by the column's name.
  values: Record<string, CountByGroupValue>;
  // How many of the matched records hold those values.
  count: number;
}

export interface CountByGroupResult {
  groups: Array<CountByGroupRow>;
  // More groups than COUNT_BY_GROUP_MAX_GROUPS: the smallest are left out.
  hasMore: boolean;
}

/*
 * A column's name as a model declares it: letters, digits and underscores,
 * not starting with a digit (`_id` is one). Whether the model has it, and
 * whether it may be grouped on, the service says (DatabaseService).
 */
const COLUMN_NAME_PATTERN: RegExp = /^[a-zA-Z_][a-zA-Z0-9_]*$/;

/*
 * The columns a request groups by: from one to COUNT_BY_GROUP_MAX_COLUMNS
 * names, each a plain identifier, each once. Whether the model has them,
 * and whether they may be grouped on, is the service's to say.
 */
export function parseCountByGroupColumns(value: unknown): Array<string> {
  if (
    !Array.isArray(value) ||
    value.length === 0 ||
    value.length > COUNT_BY_GROUP_MAX_COLUMNS
  ) {
    throw new BadDataException(
      `A grouped count names from 1 to ${COUNT_BY_GROUP_MAX_COLUMNS} columns in groupBy, as a list: ["currentMonitorStatusId"], say.`,
    );
  }

  const columns: Array<string> = [];

  for (const column of value) {
    if (typeof column !== "string" || !COLUMN_NAME_PATTERN.test(column)) {
      throw new BadDataException(
        `Each of groupBy's columns is a column's name, and ${JSON.stringify(column)} is not one.`,
      );
    }

    if (columns.includes(column)) {
      throw new BadDataException(
        `The column "${column}" is named twice in groupBy. Name each column once.`,
      );
    }

    columns.push(column);
  }

  return columns;
}

const isCountByGroupValue: (value: unknown) => value is CountByGroupValue = (
  value: unknown,
): value is CountByGroupValue => {
  return (
    value === null ||
    typeof value === "string" ||
    typeof value === "boolean" ||
    (typeof value === "number" && Number.isFinite(value))
  );
};

// The answer as the API sends it.
export function countByGroupResultToJSON(
  result: CountByGroupResult,
): JSONObject {
  return {
    groups: result.groups.map((group: CountByGroupRow): JSONObject => {
      return {
        values: { ...group.values },
        count: group.count,
      };
    }),
    hasMore: result.hasMore,
  };
}

/*
 * An answer read back: its groups, each with values of JSON's own kinds
 * and a count of no fewer than none. Null when it is not one - a page of
 * text, an older server's answer - so a strip never draws a guess.
 */
export function readCountByGroupResult(
  json: unknown,
): CountByGroupResult | null {
  if (!json || typeof json !== "object" || Array.isArray(json)) {
    return null;
  }

  const answer: JSONObject = json as JSONObject;
  const groups: unknown = answer["groups"];

  if (!Array.isArray(groups)) {
    return null;
  }

  const rows: Array<CountByGroupRow> = [];

  for (const group of groups) {
    if (!group || typeof group !== "object" || Array.isArray(group)) {
      return null;
    }

    const values: unknown = (group as JSONObject)["values"];
    const count: unknown = (group as JSONObject)["count"];

    if (
      !values ||
      typeof values !== "object" ||
      Array.isArray(values) ||
      typeof count !== "number" ||
      !Number.isInteger(count) ||
      count < 0
    ) {
      return null;
    }

    const read: Record<string, CountByGroupValue> = {};

    for (const [column, value] of Object.entries(
      values as Record<string, unknown>,
    )) {
      if (!isCountByGroupValue(value)) {
        return null;
      }

      read[column] = value;
    }

    rows.push({ values: read, count: count });
  }

  return { groups: rows, hasMore: answer["hasMore"] === true };
}
