/*
 * A GROUPED COUNT, AS AN OFFLINE FIXTURE ANSWERS IT (#12436).
 *
 * A strip of tiles over a list reads its numbers in one grouped count
 * (ModelAPI.countByGroup: POST <a model's path>/count-by-group) where it
 * asked one count a tile: the monitors' statuses, and since #12442 the
 * SLOs', the postmortems', the AI insights', the error classes', a
 * database fleet's and the data flows' kinds. DatabaseService.countByGroup
 * answers it with each
 * group of the records the query matches - the values of the columns named
 * (one to three, parseCountByGroupColumns), null where a record holds none,
 * and how many records hold them - the largest group first, at most
 * COUNT_BY_GROUP_MAX_GROUPS of them, and whether more were left out
 * (hasMore). Columns it cannot group by it refuses, saying why (a
 * BadDataException, a 400).
 *
 * A fixture that stands in for ModelAPI answers it from the records its
 * count reads, beside its count:
 *
 *   ModelAPI.countByGroup = async (options) => {
 *     return countByGroupOf({
 *       records: table(options.modelType).filter((record) => {
 *         return matchesQuery(record, options.query);
 *       }),
 *       groupBy: options.groupBy,
 *     });
 *   };
 */
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import {
  COUNT_BY_GROUP_MAX_GROUPS,
  parseCountByGroupColumns,
} from "Common/Types/Database/CountByGroup";

/*
 * A record's value as the server answers it: an id as its text (an
 * ObjectID, or one kept serialized), a date as its ISO string, a flag, a
 * number or a text as it is, and null where the record holds none.
 */
export function countByGroupValueOf(value) {
  if (value === undefined || value === null) {
    return null;
  }

  if (value instanceof Date) {
    return value.toISOString();
  }

  if (typeof value === "object") {
    if (value._type === "ObjectID" || value._type === "DateTime") {
      return countByGroupValueOf(value.value);
    }

    return value.toString();
  }

  return value;
}

/*
 * The answer to a grouped count of <records> - the ones its query matched -
 * by the columns <groupBy> names: { groups: [{ values, count }], hasMore },
 * or the server's refusal of columns it cannot group by.
 */
export function countByGroupOf(data) {
  let columns;

  try {
    columns = parseCountByGroupColumns(data.groupBy);
  } catch (error) {
    throw new HTTPErrorResponse(400, { message: error.message }, {});
  }

  const groups = new Map();

  for (const record of data.records) {
    const values = {};

    for (const column of columns) {
      values[column] = countByGroupValueOf(record[column]);
    }

    const key = JSON.stringify(values);
    const group = groups.get(key) || { values, count: 0 };
    group.count += 1;
    groups.set(key, group);
  }

  // The largest first; two of one size in the order their records came.
  const largestFirst = [...groups.values()].sort((first, second) => {
    return second.count - first.count;
  });

  return {
    groups: largestFirst.slice(0, COUNT_BY_GROUP_MAX_GROUPS),
    hasMore: largestFirst.length > COUNT_BY_GROUP_MAX_GROUPS,
  };
}
