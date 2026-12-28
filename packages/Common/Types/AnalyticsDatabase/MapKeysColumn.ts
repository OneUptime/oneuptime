/*
 * THE KEYS OF A MAP, KEPT BESIDE IT (#12226).
 *
 * A Map(String, String) column that names a mapKeysColumn (attributes ->
 * attributeKeys, labels -> labelKeys) has its keys kept a second time, as an
 * Array(String) with a bloom filter, which the attribute filters read:
 * has(attributeKeys, 'k'), hasAny(...). That column declares
 * DEFAULT mapKeys(<map>), so ClickHouse fills it from the map itself when a
 * row leaves it out, and a writer need not send every key twice: on the rows
 * ingest builds, the keys are a fifth to almost a third of a row's bytes. A
 * row that sends them still stores what it sent, and rows already stored
 * keep theirs.
 *
 * The Distributed wrapper fills a column an INSERT leaves out from its OWN
 * default, before the row reaches a shard, so the wrapper carries the
 * DEFAULT too: CREATE TABLE writes it on a new install (the wrapper is
 * created AS the local table), and DefaultAttributeKeysToMapKeys puts it on
 * the tables of an existing one.
 */
export function mapKeysDefaultExpression(mapColumnKey: string): string {
  return `mapKeys(${mapColumnKey})`;
}
