import { SkipIndex, SkipIndexExpression, SkipIndexType } from "./TableColumn";

/*
 * The attribute keys index read from the map itself (#12623, step 1): a
 * bloom filter over `mapKeys(attributes)`, one filter per granule, on the
 * Log, Span, Metric and ExceptionInstance tables.
 *
 * Why: `attributeKeys` keeps every attribute key a second time beside the
 * map, for the bloom filter (idx_attribute_keys) that `has(attributeKeys,
 * 'k')` reads. This index prunes from the map's own keys. On ClickHouse
 * 24.8 and 26.7, with either analyzer, it skips exactly the granules
 * idx_attribute_keys skips, for every way a read names a key:
 * `mapContains(attributes, 'k')`, `has(mapKeys(attributes), 'k')`,
 * `hasAny(mapKeys(attributes), [...])`, `indexHint(...)` of those, and
 * `attributes['k'] = 'v'`.
 *
 * The plan, one step per release:
 *   1. This index, built for the rows already on disk by
 *      MaterializeAttributeMapKeysIndex. The reads that already name a key
 *      through the map (mapContains in rowsWithAttribute, `attributes['k']
 *      = 'v'`) prune by it as well, the same granules; none has moved off
 *      `attributeKeys` yet.
 *   2. Once a release has it on every part: the reads that name a key move
 *      from `attributeKeys` to the map. Not before: a rare key's filter
 *      that reads the map with no index over its keys took 50 to 60% more
 *      CPU than today's (measured on 24.8 and 26.7).
 *   3. After the writers stop sending `attributeKeys` (#12622) and
 *      retention turns over: drop `attributeKeys` and idx_attribute_keys.
 *
 * Until step 3, the table carries both indexes. What that costs is measured
 * in MaterializeAttributeMapKeysIndex.
 */
export const ATTRIBUTE_MAP_KEYS_INDEX_NAME: string = "idx_attribute_map_keys";

type AttributeMapKeysSkipIndexFunction = () => SkipIndex;

// A fresh object per model, so one table's schema can never alter another's.
export const attributeMapKeysSkipIndex: AttributeMapKeysSkipIndexFunction =
  (): SkipIndex => {
    return {
      name: ATTRIBUTE_MAP_KEYS_INDEX_NAME,
      type: SkipIndexType.BloomFilter,
      params: [0.01],
      granularity: 1,
      expression: SkipIndexExpression.MapKeys,
    };
  };
