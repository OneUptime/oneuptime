/*
 * THE NAME A GROUP-BY DIMENSION IS SELECTED UNDER (issue #12543).
 *
 * The Traces and Logs Analytics charts, top lists and tables split by up to
 * two dimensions - a column of the span or log (statusCode, name,
 * severityText, ...), a resource read out of primaryEntityId (hostId, ...)
 * or an attribute key (http.route) - each selected as text under an alias
 * the statement groups by. For a column that alias was the column's own
 * name: `toString(statusCode) AS statusCode`.
 *
 * ClickHouse reads a name as an alias of the SELECT before it reads it as a
 * column (prefer_column_name_to_alias is off by default, under its analyzer
 * and the older one alike), so every other read of that column in the
 * statement - an aggregate beside it, the WHERE - read the text instead:
 *
 *   - the error count, countIf(statusCode = 2), compared a String with a
 *     number: a chart of errors split by status, and every trace table
 *     split by status, failed with NO_COMMON_TYPE;
 *   - so did a split by isRootSpan beside "root spans only" (isRootSpan = 1,
 *     the dashboard Trace Chart's default) and by isEntrySpan beside "entry
 *     spans only";
 *   - a filter on a trace id or span id beside a split by that same column
 *     read toString() of it, and the bloom filter over the column pruned
 *     nothing: the whole window was read.
 *
 * And two attribute keys that read alike (http.route, http_route) took one
 * alias in the log analytics, which ClickHouse refuses for two expressions.
 *
 * A dimension is now selected as dim_<position>_<key>, the key's characters
 * other than letters, digits and `_` made `_`: a name no column of a span or
 * a log has (AnalyticsGroupByAliases.test.ts holds every statement the two
 * analytics build to that), so a read of a column always reads the column,
 * and the position keeps two keys apart however alike they read.
 */
export function getAnalyticsDimensionAlias(
  key: string,
  position: number,
): string {
  return `dim_${position}_${key.replace(/[^a-zA-Z0-9_]/g, "_")}`;
}
