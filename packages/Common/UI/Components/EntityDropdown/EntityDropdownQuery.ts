import Includes from "../../../Types/BaseDatabase/Includes";
import IncludesAnyOfGroups from "../../../Types/BaseDatabase/IncludesAnyOfGroups";
import MultiSearch from "../../../Types/BaseDatabase/MultiSearch";
import Search from "../../../Types/BaseDatabase/Search";
import { getTypedWords } from "../../Utils/SearchWords";

/*
 * The queries an entity dropdown sends for its options: the caller's own
 * query (EntityDropdown's `query` prop, a form field's dropdownModal.query)
 * narrowed by what the reader asked for. A condition of the caller's is
 * never replaced - the reader's search and label pick are added to it.
 *
 * A query holds one condition per column, so the obvious way to add the
 * reader's search, `query[labelField] = new Search(text)`, replaced any
 * condition the caller had put on that same column: a dropdown meant to
 * offer only some rows offered every row that matched the search as soon as
 * the reader typed.
 */

// The key a word is sent under when it cannot go under the column's own.
export const ENTITY_DROPDOWN_SEARCH_KEY: string = "_entityDropdownSearch";

/*
 * The query, narrowed to the rows where one of `fields` contains `word`. It
 * goes under the column's own name when it looks in one column that has no
 * condition yet, and otherwise as a MultiSearch under a key of its own: the
 * server ANDs that with the rest of the query (QueryUtil.serializeQuery),
 * with the same case-insensitive "contains" match a Search makes.
 */
const withWord: (
  query: Record<string, unknown>,
  fields: Array<string>,
  word: string,
) => Record<string, unknown> = (
  query: Record<string, unknown>,
  fields: Array<string>,
  word: string,
): Record<string, unknown> => {
  const onlyField: string | undefined =
    fields.length === 1 ? fields[0] : undefined;

  if (onlyField && query[onlyField] === undefined) {
    return { ...query, [onlyField]: new Search(word) };
  }

  let key: string = ENTITY_DROPDOWN_SEARCH_KEY;

  while (query[key] !== undefined) {
    key = `_${key}`;
  }

  return {
    ...query,
    [key]: new MultiSearch({ fields: fields, value: word }),
  };
};

/*
 * The caller's query, narrowed to the rows that hold every typed word, in any
 * order (SearchWords): "alpha primary" finds "Alpha Service - Team X -
 * Primary". A word may be in any of `fields` (EntityDropdown's searchFields):
 * an inventory item's name or its key. A condition of the caller's on any of
 * them stays.
 */
export const withSearchIn: (
  query: Record<string, unknown>,
  fields: Array<string>,
  searchText: string,
) => Record<string, unknown> = (
  query: Record<string, unknown>,
  fields: Array<string>,
  searchText: string,
): Record<string, unknown> => {
  const searchedFields: Array<string> = fields.length > 0 ? fields : ["name"];

  return getTypedWords(searchText).reduce(
    (
      narrowed: Record<string, unknown>,
      word: string,
    ): Record<string, unknown> => {
      return withWord(narrowed, searchedFields, word);
    },
    { ...query },
  );
};

// The same in the one column that names the rows.
export const withSearch: (
  query: Record<string, unknown>,
  labelField: string,
  searchText: string,
) => Record<string, unknown> = (
  query: Record<string, unknown>,
  labelField: string,
  searchText: string,
): Record<string, unknown> => {
  return withSearchIn(query, [labelField], searchText);
};

/*
 * Whether rows can be picked by label within the caller's query: always,
 * unless the caller's query has a condition on labels that a label pick
 * cannot be added to.
 */
export const canPickByLabel: (query: Record<string, unknown>) => boolean = (
  query: Record<string, unknown>,
): boolean => {
  const existing: unknown = query["labels"];

  return (
    existing === undefined ||
    existing === null ||
    existing instanceof Includes ||
    existing instanceof IncludesAnyOfGroups
  );
};

/*
 * The caller's query, narrowed to the rows that have at least one of these
 * labels. A caller's own condition on labels is kept: one more group of
 * IncludesAnyOfGroups, which matches rows with a label from every group.
 * Null when the caller's query has a condition on labels that cannot take
 * one more (see canPickByLabel).
 */
export const withLabels: (
  query: Record<string, unknown>,
  labelIds: Array<string>,
) => Record<string, unknown> | null = (
  query: Record<string, unknown>,
  labelIds: Array<string>,
): Record<string, unknown> | null => {
  const existing: unknown = query["labels"];

  if (existing === undefined || existing === null) {
    return { ...query, labels: new Includes(labelIds) };
  }

  if (existing instanceof Includes) {
    return {
      ...query,
      labels: new IncludesAnyOfGroups([
        existing.values.map((value: unknown) => {
          return String(value);
        }),
        labelIds,
      ]),
    };
  }

  if (existing instanceof IncludesAnyOfGroups) {
    return {
      ...query,
      labels: new IncludesAnyOfGroups([...existing.groups, labelIds]),
    };
  }

  return null;
};
