import BadDataException from "../Exception/BadDataException";

/*
 * THE TABLES OF A DATAVERSE ENVIRONMENT WATCHED BESIDE ITS DEFAULT ONES (#12552).
 *
 * An environment holds hundreds of tables, most of them Microsoft's, and
 * every watched table is billed, so Data Observability watches its core
 * business tables and the environment's own custom tables by default
 * (DataverseApi's selectDataverseTables). Any other table - one of
 * Microsoft's apps, such as Field Service's Work Orders - is watched once
 * it is named: on the database's Settings page, kept on the store
 * (DataStore.watchedTables), or in the connection's "tables". A table is
 * named by its logical name, as Power Apps shows it: msdyn_workorder, never
 * its display name.
 */

// The most tables one environment names to watch, in either place.
export const MAX_WATCHED_DATAVERSE_TABLES: number = 500;

// A table's logical name: lower-case letters, digits and underscores, starting with a letter.
export const DATAVERSE_LOGICAL_NAME_PATTERN: RegExp = /^[a-z][a-z0-9_]{0,127}$/;

/*
 * What a person writes between two names: a new line, a comma or a
 * semicolon. Never a space, so a display name written by mistake ("Work
 * Order") is one name that is no logical name, said back as written,
 * rather than two tables that happen to be words.
 */
const SEPARATORS: RegExp = /[\r\n,;]+/;

// The longest name an answer says back.
const MAX_WRITTEN_NAME_LENGTH: number = 60;

export interface WatchedDataverseTablesRead {
  // The logical names, in lower case, each once, in the order written.
  tables: Array<string>;
  // What was written that is no logical name, as written.
  invalid: Array<string>;
}

/*
 * What a person wrote, read: a list, or text with a name per line. A name
 * in capitals (msdyn_WorkOrder, its schema name) is its logical name in
 * lower case.
 */
export function parseWatchedDataverseTables(
  value: unknown,
): WatchedDataverseTablesRead {
  const items: Array<unknown> = Array.isArray(value)
    ? value
    : typeof value === "string"
      ? value.split(SEPARATORS)
      : [];
  const tables: Array<string> = [];
  const invalid: Array<string> = [];

  for (const item of items) {
    const written: string = typeof item === "string" ? item.trim() : "";

    if (!written) {
      continue;
    }

    const name: string = written.toLowerCase();

    if (!DATAVERSE_LOGICAL_NAME_PATTERN.test(name)) {
      const said: string = written.slice(0, MAX_WRITTEN_NAME_LENGTH);

      if (!invalid.includes(said)) {
        invalid.push(said);
      }

      continue;
    }

    if (!tables.includes(name)) {
      tables.push(name);
    }
  }

  return { tables, invalid };
}

/*
 * The tables a store names, read as a collection reads anything it did
 * not write: what is no logical name is left out, and no more than the
 * most one environment names.
 */
export function readWatchedDataverseTables(value: unknown): Array<string> {
  return parseWatchedDataverseTables(value).tables.slice(
    0,
    MAX_WATCHED_DATAVERSE_TABLES,
  );
}

// Why what was written cannot be saved, naming what is no logical name.
export function describeInvalidDataverseTables(invalid: Array<string>): string {
  const quoted: Array<string> = invalid.slice(0, 3).map((name: string) => {
    return `"${name}"`;
  });
  const named: string =
    invalid.length > 3 ? `${quoted.join(", ")}, ...` : quoted.join(", ");

  return invalid.length === 1
    ? `${named} is not a table's logical name. Name each table by its logical name, as Power Apps shows it, such as msdyn_workorder.`
    : `${named} are not tables' logical names. Name each table by its logical name, as Power Apps shows it, such as msdyn_workorder.`;
}

/*
 * What is saved: the logical names written, each once, or null when none
 * is. Throws, saying why, when something written is no logical name - a
 * display name, say - or more tables are named than one environment may.
 */
export function normalizeWatchedDataverseTables(
  value: unknown,
): Array<string> | null {
  const read: WatchedDataverseTablesRead = parseWatchedDataverseTables(value);

  if (read.invalid.length > 0) {
    throw new BadDataException(describeInvalidDataverseTables(read.invalid));
  }

  if (read.tables.length > MAX_WATCHED_DATAVERSE_TABLES) {
    throw new BadDataException(
      `${read.tables.length} tables are named: name at most ${MAX_WATCHED_DATAVERSE_TABLES}.`,
    );
  }

  return read.tables.length > 0 ? read.tables : null;
}
