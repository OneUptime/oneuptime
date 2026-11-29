import FilterGroups from "../../../../Types/BaseDatabase/FilterGroups";
import LinkedTo from "../../../../Types/BaseDatabase/LinkedTo";
import MultiSearch from "../../../../Types/BaseDatabase/MultiSearch";
import OwnedBy from "../../../../Types/BaseDatabase/OwnedBy";

/*
 * THE COLUMNS OF ITS OWN RECORD A QUERY COMPARES, for every rule that
 * narrows a read by the columns its filter names (#11429): a match on a
 * column says what it holds, so a column read on fewer records than the
 * read reaches narrows the read to those records - one kept to its owners
 * (OwnedScopePermission.getTeamListsOfColumnsKeptToOwnersNamed) or to some
 * labels (AccessControlPermission.getColumnsNamedByQuery).
 *
 * A key of the query is a column, but for the filter shapes whose key is
 * none (QueryPermission.checkQueryPermission checks each by its class):
 *
 *   - a free-text search (MultiSearch) compares the fields it reads;
 *   - a filter of several groups (FilterGroups) the columns each group
 *     compares (#11211);
 *   - a filter by linked records (LinkedTo, #11073) the relations it
 *     names: each is a column of the record, holding the records it links
 *     to. The Owned scope read only its key, and so never weighed a
 *     relation it names against the columns kept to owners (#11429);
 *   - a filter by owners (OwnedBy) none: it reads the owner tables, held to
 *     their own read (QueryPermission.checkOwnedByPermission).
 *
 * FILTER_SHAPES lists each such shape, and QueryColumnsComparedGuard holds
 * it to the shapes the query check knows: a new one fails it until it is
 * read here, so no rule that narrows by a filter's columns skips it.
 */

// A filter shape whose key is no column, and the columns it compares.
export interface FilterShape {
  // The shape's class, as the query check tells it.
  shape: { new (...args: Array<never>): unknown };
  columnsOf: (value: unknown) => Array<string>;
}

export const FILTER_SHAPES: ReadonlyArray<FilterShape> = [
  {
    shape: MultiSearch,
    columnsOf: (value: unknown): Array<string> => {
      return [...((value as MultiSearch).fields || [])];
    },
  },
  {
    shape: FilterGroups,
    columnsOf: (value: unknown): Array<string> => {
      return [...(value as FilterGroups).columns];
    },
  },
  {
    shape: LinkedTo,
    columnsOf: (value: unknown): Array<string> => {
      return Object.keys((value as LinkedTo).relations || {});
    },
  },
  {
    shape: OwnedBy,
    columnsOf: (): Array<string> => {
      return [];
    },
  },
];

export default class QueryColumnsCompared {
  /*
   * The columns of the query's own record it compares, each once, in the
   * order the query names them: its keys, and for a filter shape whose key
   * is no column (FILTER_SHAPES) the columns that shape compares instead.
   */
  public static getColumns(query: unknown): Array<string> {
    const named: Set<string> = new Set<string>();

    if (!query || typeof query !== "object" || Array.isArray(query)) {
      return [];
    }

    for (const key of Object.keys(query)) {
      const value: unknown = (query as Record<string, unknown>)[key];

      const shape: FilterShape | undefined = FILTER_SHAPES.find(
        (each: FilterShape): boolean => {
          return value instanceof each.shape;
        },
      );

      if (!shape) {
        named.add(key);
        continue;
      }

      for (const column of shape.columnsOf(value)) {
        named.add(column);
      }
    }

    return Array.from(named);
  }
}
