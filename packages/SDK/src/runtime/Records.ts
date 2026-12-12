import {
  decodeField,
  decodeWireValue,
  encodeBuffer,
  encodeDateTime,
  encodeHashedString,
  encodeObjectId,
  isPlainObject,
  setOwn,
  wireTypeOf,
} from "./Codec";
import type {
  AnalyticsColumnDescriptor,
  AnyDatabaseModelDescriptor,
  AnyModelDescriptor,
  DatabaseColumnDescriptor,
  RelationDescriptor,
} from "./Descriptor";
import type { JSONObject } from "./Json";
import {
  FILTER_GROUPS_QUERY_KEY,
  FILTER_TYPES,
  TEXT_FILTER_TYPES,
} from "./Query";

/*
 * A record as the API reads and writes it, by its model's descriptor: each
 * column's value in the wire's form for its type (Codec.ts), each related
 * record by its own model's descriptor.
 */

// The descriptors of the models a record's relations lead to, by table.
export type ModelRegistry = ReadonlyMap<string, AnyDatabaseModelDescriptor>;

export function createModelRegistry(
  descriptors: ReadonlyArray<AnyDatabaseModelDescriptor>,
): ModelRegistry {
  return new Map<string, AnyDatabaseModelDescriptor>(
    descriptors.map(
      (
        descriptor: AnyDatabaseModelDescriptor,
      ): [string, AnyDatabaseModelDescriptor] => {
        return [descriptor.tableName, descriptor];
      },
    ),
  );
}

/*
 * Where a value goes: the `data` of a create or an update, or a query. The
 * server reads a Postgres model's data and every query with Common's
 * JSONFunctions, which takes the wire's form. A ClickHouse model's data is
 * read column by column (CommonModel.setColumnValue), which takes a date as
 * its text and an id as it is.
 */
export type Purpose = "write" | "query";

type ColumnDescriptor = DatabaseColumnDescriptor | AnalyticsColumnDescriptor;

// The entry of a descriptor's map under `key`: its own, never one an object inherits.
function ownEntry<T>(
  map: Readonly<Record<string, T>>,
  key: string,
): T | undefined {
  return Object.prototype.hasOwnProperty.call(map, key) ? map[key] : undefined;
}

function columnOf(
  descriptor: AnyModelDescriptor,
  key: string,
): ColumnDescriptor | undefined {
  return ownEntry<ColumnDescriptor>(descriptor.columns, key);
}

function relationOf(
  descriptor: AnyModelDescriptor,
  key: string,
): RelationDescriptor | undefined {
  return descriptor.kind === "Database"
    ? ownEntry<RelationDescriptor>(descriptor.relations, key)
    : undefined;
}

/*
 * A column's value as the server reads it: a date as a DateTime, bytes as a
 * Buffer, a secret the server hashes as a HashedString, and an id as an
 * ObjectID - as Common's models hold them, and so as the dashboard sends
 * them. A record's own id (`_id`) is text, as the models hold it.
 */
export function encodeValue(
  descriptor: AnyModelDescriptor,
  column: ColumnDescriptor,
  value: unknown,
  purpose: Purpose,
): unknown {
  const asText: boolean =
    descriptor.kind === "AnalyticsDatabase" && purpose === "write";

  if (value instanceof Date) {
    return asText ? value.toISOString() : encodeDateTime(value);
  }

  if (value instanceof Uint8Array) {
    return encodeBuffer(value);
  }

  if (typeof value !== "string") {
    return value;
  }

  if ("hashed" in column && column.hashed) {
    return encodeHashedString(value);
  }

  const isOwnId: boolean = "primary" in column && column.primary === true;

  return column.type === "Object ID" && !isOwnId && !asText
    ? encodeObjectId(value)
    : value;
}

/*
 * A related record whose model's descriptor the client was not given: its
 * dates and bytes in the wire's form, everything else as it is.
 */
function encodeUnknownRecord(record: Record<string, unknown>): JSONObject {
  const out: Record<string, unknown> = {};

  for (const key of Object.keys(record)) {
    const value: unknown = record[key];

    if (value instanceof Date) {
      setOwn(out, key, encodeDateTime(value));
    } else if (value instanceof Uint8Array) {
      setOwn(out, key, encodeBuffer(value));
    } else if (value !== undefined) {
      setOwn(out, key, value);
    }
  }

  return out as JSONObject;
}

function encodeRelated(
  relation: RelationDescriptor,
  value: unknown,
  registry: ModelRegistry,
): unknown {
  const target: AnyDatabaseModelDescriptor | undefined = registry.get(
    relation.target,
  );

  const encodeOne: (item: unknown) => unknown = (item: unknown): unknown => {
    if (!isPlainObject(item)) {
      return item;
    }

    return target
      ? encodeRecord(target, item, registry)
      : encodeUnknownRecord(item);
  };

  return Array.isArray(value) ? value.map(encodeOne) : encodeOne(value);
}

// A record to create, or the fields of one to change, as the API's `data`.
export function encodeRecord(
  descriptor: AnyModelDescriptor,
  record: Readonly<Record<string, unknown>>,
  registry: ModelRegistry,
): JSONObject {
  const out: Record<string, unknown> = {};

  for (const key of Object.keys(record)) {
    const value: unknown = record[key];

    if (value === undefined) {
      continue;
    }

    const column: ColumnDescriptor | undefined = columnOf(descriptor, key);
    const relation: RelationDescriptor | undefined = relationOf(
      descriptor,
      key,
    );

    if (column) {
      setOwn(out, key, encodeValue(descriptor, column, value, "write"));
    } else if (relation) {
      setOwn(out, key, encodeRelated(relation, value, registry));
    } else {
      setOwn(out, key, value);
    }
  }

  return out as JSONObject;
}

// A filter's value: each value of a list (and of a list of lists) on its own.
function encodeOperand(
  encode: (value: unknown) => unknown,
  value: unknown,
): unknown {
  if (Array.isArray(value)) {
    return value.map((item: unknown): unknown => {
      return encodeOperand(encode, item);
    });
  }

  return encode(value);
}

// A field's value or filter in a query, its values written by `encode`.
function encodeFieldFilter(
  encode: (value: unknown) => unknown,
  filter: unknown,
): unknown {
  const type: string | undefined = wireTypeOf(filter);

  if (type === undefined || !FILTER_TYPES.has(type)) {
    return encodeOperand(encode, filter);
  }

  // Text the server matches - a search, a pattern - is not a value of the column.
  if (TEXT_FILTER_TYPES.has(type)) {
    return filter;
  }

  const out: Record<string, unknown> = {};

  for (const [key, value] of Object.entries(
    filter as Record<string, unknown>,
  )) {
    const isOperand: boolean =
      key === "value" || key === "startValue" || key === "endValue";

    setOwn(out, key, isOperand ? encodeOperand(encode, value) : value);
  }

  return out;
}

/*
 * A query's FilterGroups: each group a query of the record's own columns,
 * which the server reads with JSONFunctions as it reads the query.
 */
function encodeFilterGroups(
  descriptor: AnyModelDescriptor,
  filter: Record<string, unknown>,
): Record<string, unknown> {
  const out: Record<string, unknown> = {};

  for (const [key, value] of Object.entries(filter)) {
    setOwn(
      out,
      key,
      key === "groups" && Array.isArray(value)
        ? value.map((group: unknown): unknown => {
            return isPlainObject(group)
              ? encodeQuery(descriptor, group)
              : group;
          })
        : value,
    );
  }

  return out;
}

// A query (list, count), its values in the wire's form for their columns.
export function encodeQuery(
  descriptor: AnyModelDescriptor,
  query: Readonly<Record<string, unknown>>,
): JSONObject {
  const out: Record<string, unknown> = {};

  for (const key of Object.keys(query)) {
    const filter: unknown = query[key];

    if (filter === undefined) {
      continue;
    }

    const column: ColumnDescriptor | undefined = columnOf(descriptor, key);

    if (column) {
      setOwn(
        out,
        key,
        encodeFieldFilter((value: unknown): unknown => {
          return encodeValue(descriptor, column, value, "query");
        }, filter),
      );
    } else if (relationOf(descriptor, key)) {
      // Related records are asked for by their ids.
      setOwn(
        out,
        key,
        encodeFieldFilter((value: unknown): unknown => {
          return typeof value === "string" ? encodeObjectId(value) : value;
        }, filter),
      );
    } else if (
      key === FILTER_GROUPS_QUERY_KEY &&
      wireTypeOf(filter) === "FilterGroups"
    ) {
      setOwn(
        out,
        key,
        encodeFilterGroups(descriptor, filter as Record<string, unknown>),
      );
    } else {
      // owners and linkedTo name records by their ids as text, as Common's OwnedBy and LinkedTo write them.
      setOwn(out, key, filter);
    }
  }

  return out as JSONObject;
}

// A related record whose model's descriptor the client was not given: each value the wire's form names.
function decodeUnknownRecord(
  record: Record<string, unknown>,
): Record<string, unknown> {
  const out: Record<string, unknown> = {};

  for (const key of Object.keys(record)) {
    setOwn(out, key, decodeWireValue(record[key]));
  }

  return out;
}

function decodeRelated(
  relation: RelationDescriptor,
  value: unknown,
  registry: ModelRegistry,
): unknown {
  const target: AnyDatabaseModelDescriptor | undefined = registry.get(
    relation.target,
  );

  const decodeOne: (item: unknown) => unknown = (item: unknown): unknown => {
    if (!isPlainObject(item)) {
      return item;
    }

    return target
      ? decodeRecord(target, item, registry)
      : decodeUnknownRecord(item);
  };

  return Array.isArray(value) ? value.map(decodeOne) : decodeOne(value);
}

// A record the API answered with, each field as its model's interface types it.
export function decodeRecord(
  descriptor: AnyModelDescriptor,
  record: Record<string, unknown>,
  registry: ModelRegistry,
): Record<string, unknown> {
  const out: Record<string, unknown> = {};

  for (const key of Object.keys(record)) {
    const value: unknown = record[key];
    const column: ColumnDescriptor | undefined = columnOf(descriptor, key);
    const relation: RelationDescriptor | undefined = relationOf(
      descriptor,
      key,
    );

    if (column) {
      setOwn(out, key, decodeField(column.tsType, value));
    } else if (relation) {
      setOwn(out, key, decodeRelated(relation, value, registry));
    } else {
      setOwn(out, key, value);
    }
  }

  return out;
}
