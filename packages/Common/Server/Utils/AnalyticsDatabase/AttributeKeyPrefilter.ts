import TableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import { SQL, Statement } from "./Statement";

/*
 * ONLY THE GRANULES THAT HOLD ONE OF THESE ATTRIBUTES (#12348).
 *
 * attributes['x'] decompresses the row's whole attribute map, whatever x
 * is. A read that only wants the rows holding one of a few attributes - a
 * job's name, a database system, a route - names their keys here, and the
 * bloom filter over the rows' attribute keys (idx_attribute_keys) skips
 * every granule that holds none of them: its map is never read.
 *
 * It narrows the granules read, never the rows (indexHint): the read still
 * tests the attribute itself, as it did without it, which is what keeps its
 * result the same. A plain hasAny(attributeKeys, ...) in the WHERE would
 * test every row of the granules kept as well, reading their whole key
 * arrays beside their maps: where the attribute is in every granule, as a
 * route is, 45% more to decompress than with no filter at all. The hint
 * reads the index alone (from ClickHouse 25.3; 24.8 reads the key arrays
 * for it as for a filter). ClickHouse 24.8 to 26.7 prune by it alike.
 *
 * The bloom filter prunes by a constant only: the keys go as one plain
 * Array(String) parameter, which ClickHouse puts in the query before it
 * plans the read. An attribute's name holds no word the security scans
 * look for, so the parameter is never sent hex encoded (Statement), which
 * ClickHouse would decode only as the read runs, past the index.
 */
export function granulesWithAnyAttributeKey(
  keys: ReadonlyArray<string>,
): Statement {
  return SQL`indexHint(hasAny(attributeKeys, ${{
    type: TableColumnType.ArrayText,
    value: [...keys],
  }}))`;
}

/*
 * THE ROWS THAT HOLD AN ATTRIBUTE (#12510): a facet's values, a group by
 * an attribute. The granules that hold its key, by the index alone
 * (granulesWithAnyAttributeKey), and of those the rows whose map holds it.
 *
 * It was has(attributeKeys, key) AND mapContains(attributes, key): the
 * same rows, and the same granules skipped, but has() in the WHERE read
 * and decompressed every kept row's key array beside its map. Where the
 * key is in every granule, as a route or a method is, that was 48% more
 * to decompress than the map alone for a span or a log, and 32% more for
 * a metric or an exception (AttributeFacetPrefilterClickhouseIntegration).
 */
export function rowsWithAttribute(key: string): Statement {
  const statement: Statement = granulesWithAnyAttributeKey([key]);

  statement.append(
    SQL` AND mapContains(attributes, ${{
      type: TableColumnType.Text,
      value: key,
    }})`,
  );

  return statement;
}
