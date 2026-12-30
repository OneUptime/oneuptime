import MultiSearch from "../../Types/BaseDatabase/MultiSearch";
import Search from "../../Types/BaseDatabase/Search";

/*
 * The words a picker asked the server for in one column, in the order they
 * were typed. A name is found by its words (#14304), so each is a condition of
 * its own: the first the column's Search, the others MultiSearches the server
 * ANDs with it (EntityDropdownQuery.withSearch). None when it did not search.
 */
export function searchedWords(
  query: Record<string, unknown> | undefined,
  column: string,
): Array<string> {
  const first: unknown = query?.[column];

  if (!query || !(first instanceof Search)) {
    return [];
  }

  const others: Array<string> = [];

  for (const condition of Object.values(query)) {
    if (
      condition instanceof MultiSearch &&
      condition.fields.length === 1 &&
      condition.fields[0] === column
    ) {
      others.push(condition.value);
    }
  }

  return [first.toString(), ...others];
}
